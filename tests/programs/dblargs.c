#include <stdio.h>
#include <stdlib.h>
double avg(double a,double b){return (a+b)/2.0;} int main(){double r=avg(1.0,4.0); printf("%f\n",r); if(r>2.0) printf("maior\n"); return 0;}